import AppKit
import SwiftUI
import os.log

@MainActor
final class MacMenuBarStatus: ObservableObject {
    @Published var usesEnglish = false

    func text(_ zh: String, _ en: String) -> String {
        usesEnglish ? en : zh
    }

    @Published var robotConnected: Bool = false
    @Published var ros2State: String = "starting"
    @Published var ros2TopicCount: Int = 0
    @Published var dshState: String = "starting"
    @Published var dshConsoleReady: Bool = false
    @Published var dshVersion: String = "0.2.2-rc.5-macos"
    @Published var lanUrl: String?
    @Published var httpPort: UInt16 = 0
    @Published var dashboardUrl: URL?

    var connectionLabel: String {
        robotConnected ? text("机器人 · 已连接", "Robot · Connected") : text("机器人 · 待机未连", "Robot · Disconnected")
    }

    var ros2Label: String {
        switch ros2State {
        case "running":
            return ros2TopicCount > 0 ? text("ROS 2 · 运行中 (\(ros2TopicCount) 话题)", "ROS 2 · Running (\(ros2TopicCount) topics)") : text("ROS 2 · 运行中", "ROS 2 · Running")
        case "starting":
            return text("ROS 2 · 启动中", "ROS 2 · Starting")
        case "error":
            return text("ROS 2 · 异常", "ROS 2 · Error")
        default:
            return text("ROS 2 · 未运行", "ROS 2 · Stopped")
        }
    }

    func dshLabel(isProcessRunning: Bool) -> String {
        if dshState == "running" && dshConsoleReady {
            return text("内嵌 DSH · 就绪", "Embedded DSH · Ready")
        }
        switch dshState {
        case "running":
            return text("内嵌 DSH · 运行中", "Embedded DSH · Running")
        case "starting":
            return text("内嵌 DSH · 启动中", "Embedded DSH · Starting")
        case "error":
            return text("内嵌 DSH · 异常", "Embedded DSH · Error")
        default:
            return isProcessRunning ? text("内嵌 DSH · 初始化中", "Embedded DSH · Initializing") : text("内嵌 DSH · 未启动", "Embedded DSH · Stopped")
        }
    }

    var bestShareUrl: String? {
        if let lan = lanUrl, !lan.isEmpty {
            return lan
        }
        return dashboardUrl?.absoluteString
    }
}

@MainActor
final class MacRuntimeCoordinator: ObservableObject {
    @Published var dashboardUrl: URL?
    @Published var startupError: String?
    var statusMessage: String {
        menuStatus.text("正在启动本机 Beni 内核、ROS 2 DDS 与内嵌 DeepSeek Harness…", "Starting the Beni daemon, ROS 2 DDS, and embedded DeepSeek Harness…")
    }
    @Published var reloadNonce: Int = 0

    /// Isolated status store observed only by `MenuBarExtra` so 3s telemetry polling
    /// never triggers unnecessary SwiftUI re-renders of the main `WKWebView`.
    let menuStatus = MacMenuBarStatus()

    private let logger = Logger(subsystem: "com.soarlab.ohmybeni.macos", category: "Coordinator")
    private let audioManager = MacNativeAudioManager()
    private let daemonBridge: MacBeniDaemonBridge
    private let dshRuntime = MacEmbeddedDshRuntime()
    private var booted = false
    private var statusPollTask: Task<Void, Never>?

    init() {
        let bridge = MacBeniDaemonBridge(audioManager: audioManager)
        self.daemonBridge = bridge
        let settingsURL = bridge.dataDir.appendingPathComponent("secrets/conversation-language.json")
        if let data = try? Data(contentsOf: settingsURL),
           let settings = try? JSONDecoder().decode([String: String].self, from: data) {
            menuStatus.usesEnglish = settings["language"] == "en"
        }
        let dsh = self.dshRuntime

        // Register thread-safe shutdown immediately so even an early SIGTERM cleans everything up
        MacShutdownRegistry.shared.register {
            dsh.stop()
            bridge.stop()
        }
    }

    var isDshProcessRunning: Bool {
        dshRuntime.isRunning
    }

    var httpPort: UInt16 {
        menuStatus.httpPort
    }

    var bestShareUrl: String? {
        menuStatus.bestShareUrl
    }

    func bootIfNeeded() {
        guard !booted else { return }
        booted = true

        guard let stagedRoot = Bundle.main.resourceURL?.appendingPathComponent("staged", isDirectory: true) else {
            startupError = menuStatus.text("未找到内置资源目录 Contents/Resources/staged/", "Bundled resources not found in Contents/Resources/staged/")
            return
        }
        let staticDir = stagedRoot.appendingPathComponent("dashboard-dist", isDirectory: true)
        let nodeBinary = stagedRoot
            .appendingPathComponent("runtime", isDirectory: true)
            .appendingPathComponent("bin", isDirectory: true)
            .appendingPathComponent("node")
        let dshBootScript = stagedRoot
            .appendingPathComponent("dsh-mobile-runtime", isDirectory: true)
            .appendingPathComponent("src", isDirectory: true)
            .appendingPathComponent("mobile-dsh-boot.mjs")
        let bundledSoul = stagedRoot.appendingPathComponent("SOUL.md")

        let bridge = self.daemonBridge
        let dsh = self.dshRuntime
        let log = self.logger

        Task.detached(priority: .userInitiated) { [weak self] in
            do {
                let port = try bridge.start(staticDir: staticDir, bundledSoulUrl: bundledSoul)
                let url = URL(string: "http://127.0.0.1:\(port)/")

                if let env = bridge.fetchDshEnv() {
                    let dshHome = bridge.dataDir.appendingPathComponent("dsh-home", isDirectory: true)
                    let soulPath = bridge.dataDir.appendingPathComponent("SOUL.md").path
                    dsh.start(
                        config: MacEmbeddedDshRuntime.LaunchConfig(
                            nodeBinaryUrl: nodeBinary,
                            bootScriptUrl: dshBootScript,
                            dshHomeDir: dshHome,
                            soulPath: soulPath,
                            env: env
                        )
                    )
                } else {
                    log.warning("Unable to read DSH launch env from BeniMobile handle")
                }

                await MainActor.run {
                    guard let self else { return }
                    self.menuStatus.httpPort = port
                    self.menuStatus.dashboardUrl = url
                    self.dashboardUrl = url
                    self.startStatusPolling(port: port)
                }
            } catch {
                log.error("Failed to boot BeniMobile macOS daemon: \(error.localizedDescription, privacy: .public)")
                await MainActor.run {
                    self?.startupError = error.localizedDescription
                }
            }
        }
    }

    func retryBoot() {
        startupError = nil
        booted = false
        bootIfNeeded()
    }

    func triggerHaptic(_ style: String) {
        let pattern: NSHapticFeedbackManager.FeedbackPattern
        switch style {
        case "error", "heavy":
            pattern = .generic
        case "warning", "medium":
            pattern = .levelChange
        default:
            pattern = .alignment
        }
        NSHapticFeedbackManager.defaultPerformer.perform(pattern, performanceTime: .now)
    }

    func setMicActive(_ active: Bool) {
        logger.debug("WebView native mic active state: \(active)")
    }

    func saveDeepSeekApiKey(_ key: String) {
        _ = MacKeychainStore.saveDeepSeekApiKey(key)
        restartEmbeddedDsh()
    }

    func refreshSystemVoice() -> MacSystemVoiceInfo? {
        daemonBridge.reportSystemTtsVoiceInfo(port: daemonBridge.httpPort)
    }

    func setSystemVoicePrefs(useSystemTts: Bool?, useSystemAsr: Bool?) {
        daemonBridge.setSystemVoicePrefs(useSystemTts: useSystemTts, useSystemAsr: useSystemAsr)
    }

    func openSystemSettings() {
        if let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone") {
            NSWorkspace.shared.open(url)
        }
    }

    func openInBrowser() {
        guard let url = dashboardUrl else { return }
        NSWorkspace.shared.open(url)
    }

    func copyLanUrl() {
        guard let str = bestShareUrl else { return }
        let pb = NSPasteboard.general
        pb.clearContents()
        pb.setString(str, forType: .string)
        triggerHaptic("light")
    }

    func reloadWebView() {
        reloadNonce &+= 1
    }

    func handleSystemWake() {
        logger.info("macOS woke from sleep — refreshing VideoToolbox decoder sessions")
        daemonBridge.onLifecycle(.foreground)
    }

    func disconnectRobot() {
        triggerHaptic("light")
        guard httpPort > 0, let url = URL(string: "http://127.0.0.1:\(httpPort)/api/disconnect") else {
            return
        }
        var req = URLRequest(url: url)
        req.httpMethod = "POST"
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.httpBody = Data("{}".utf8)
        req.timeoutInterval = 3.0
        Task.detached(priority: .userInitiated) { [weak self] in
            if let (_, resp) = try? await URLSession.shared.data(for: req),
               let http = resp as? HTTPURLResponse,
               (200..<300).contains(http.statusCode)
            {
                await MainActor.run {
                    self?.menuStatus.robotConnected = false
                }
            }
        }
    }

    func triggerEmergencyStop() {
        triggerHaptic("error")
        daemonBridge.onLifecycle(.emergencyStop)

        guard httpPort > 0, let url = URL(string: "http://127.0.0.1:\(httpPort)/api/estop") else {
            return
        }
        var req = URLRequest(url: url)
        req.httpMethod = "POST"
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.httpBody = try? JSONEncoder().encode([
            "by": "macos-menubar",
            "reason": menuStatus.text("macOS 原生菜单栏 / Cmd+Shift+E 急停", "Emergency stop from the macOS menu or Cmd+Shift+E")
        ])
        req.timeoutInterval = 3.0
        Task.detached(priority: .userInitiated) {
            _ = try? await URLSession.shared.data(for: req)
        }
    }

    func restartEmbeddedDsh() {
        menuStatus.dshState = "starting"
        menuStatus.dshConsoleReady = false
        let dsh = self.dshRuntime
        Task.detached(priority: .userInitiated) {
            dsh.restart()
        }
    }

    private func startStatusPolling(port: UInt16) {
        statusPollTask?.cancel()
        statusPollTask = Task { [weak self] in
            let sessionConfig = URLSessionConfiguration.ephemeral
            sessionConfig.timeoutIntervalForRequest = 2.0
            sessionConfig.timeoutIntervalForResource = 3.0
            let session = URLSession(configuration: sessionConfig)

            while !Task.isCancelled {
                await self?.pollDaemonStatus(port: port, session: session)
                try? await Task.sleep(nanoseconds: 3_000_000_000)
            }
        }
    }

    private struct HealthResponse: Decodable, Sendable {
        let connected: Bool?
    }

    private struct Ros2Monitor: Decodable, Sendable {
        let topics: [Ros2TopicStub]?
    }

    private struct Ros2TopicStub: Decodable, Sendable {
        let name: String?
    }

    private struct Ros2Data: Decodable, Sendable {
        let state: String?
        let monitor: Ros2Monitor?
    }

    private struct Ros2Envelope: Decodable, Sendable {
        let data: Ros2Data?
    }

    private struct DshData: Decodable, Sendable {
        let state: String?
        let console_ready: Bool?
        let version: String?
    }

    private struct DshEnvelope: Decodable, Sendable {
        let data: DshData?
    }

    private struct NetworkData: Decodable, Sendable {
        let primary_lan_url: String?
    }

    private struct NetworkEnvelope: Decodable, Sendable {
        let data: NetworkData?
    }

    private func pollDaemonStatus(port: UInt16, session: URLSession) async {
        let english = daemonBridge.speechLocale.hasPrefix("en")
        if menuStatus.usesEnglish != english {
            objectWillChange.send() // Refresh scene commands as well as the observed menu bar.
            menuStatus.usesEnglish = english
        }

        async let healthRes: HealthResponse? = Self.fetchDecoded(
            url: "http://127.0.0.1:\(port)/api/health",
            session: session
        )
        async let ros2Res: Ros2Envelope? = Self.fetchDecoded(
            url: "http://127.0.0.1:\(port)/api/ros2/status",
            session: session
        )
        async let dshRes: DshEnvelope? = Self.fetchDecoded(
            url: "http://127.0.0.1:\(port)/api/dsh/status",
            session: session
        )
        async let netRes: NetworkEnvelope? = Self.fetchDecoded(
            url: "http://127.0.0.1:\(port)/api/server/network",
            session: session
        )

        let (health, ros2, dsh, net) = await (healthRes, ros2Res, dshRes, netRes)

        if let connected = health?.connected, menuStatus.robotConnected != connected {
            menuStatus.robotConnected = connected
        }

        if let data = ros2?.data {
            if let state = data.state, menuStatus.ros2State != state {
                menuStatus.ros2State = state
            }
            if let topics = data.monitor?.topics, menuStatus.ros2TopicCount != topics.count {
                menuStatus.ros2TopicCount = topics.count
            }
        }

        if let data = dsh?.data {
            if let state = data.state, menuStatus.dshState != state {
                menuStatus.dshState = state
            }
            if let ready = data.console_ready, menuStatus.dshConsoleReady != ready {
                menuStatus.dshConsoleReady = ready
            }
            if let ver = data.version, !ver.isEmpty, menuStatus.dshVersion != ver {
                menuStatus.dshVersion = ver
            }
        }

        if let primary = net?.data?.primary_lan_url, !primary.isEmpty, menuStatus.lanUrl != primary {
            menuStatus.lanUrl = primary
        }
    }

    private nonisolated static func fetchDecoded<T: Decodable & Sendable>(
        url urlStr: String,
        session: URLSession
    ) async -> T? {
        guard let url = URL(string: urlStr) else { return nil }
        do {
            let (data, _) = try await session.data(from: url)
            return try JSONDecoder().decode(T.self, from: data)
        } catch {
            return nil
        }
    }
}

struct MacCockpitRootView: View {
    @ObservedObject var coordinator: MacRuntimeCoordinator
    @Environment(\.openWindow) private var openWindow

    var body: some View {
        ZStack {
            Color(red: 0.969, green: 0.961, blue: 0.945)
                .ignoresSafeArea()

            if let url = coordinator.dashboardUrl {
                MacCockpitWebView(
                    url: url,
                    reloadNonce: coordinator.reloadNonce,
                    onHaptic: { coordinator.triggerHaptic($0) },
                    onMicActive: { coordinator.setMicActive($0) },
                    onSetDeepSeekApiKey: { coordinator.saveDeepSeekApiKey($0) },
                    refreshSystemVoice: { coordinator.refreshSystemVoice() },
                    onSetSystemVoicePrefs: { coordinator.setSystemVoicePrefs(useSystemTts: $0, useSystemAsr: $1) },
                    onOpenSettings: { coordinator.openSystemSettings() }
                )
            } else if let error = coordinator.startupError {
                VStack(spacing: 16) {
                    Image(systemName: "exclamationmark.triangle.fill")
                        .font(.system(size: 40))
                        .foregroundStyle(Color(red: 0.851, green: 0.365, blue: 0.224))
                    Text(coordinator.menuStatus.text("OhMyBeni 内核启动失败", "OhMyBeni could not start"))
                        .font(.title3.weight(.semibold))
                    Text(error)
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.center)
                        .frame(maxWidth: 480)
                    Button(coordinator.menuStatus.text("重试启动", "Retry")) {
                        coordinator.retryBoot()
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(Color(red: 0.851, green: 0.365, blue: 0.224))
                }
                .padding(32)
            } else {
                VStack(spacing: 16) {
                    ProgressView()
                        .controlSize(.large)
                        .tint(Color(red: 0.851, green: 0.365, blue: 0.224))
                    Text("OhMyBeni")
                        .font(.title2.weight(.semibold))
                        .foregroundStyle(Color(red: 0.14, green: 0.13, blue: 0.12))
                    Text(coordinator.statusMessage)
                        .font(.callout)
                        .foregroundStyle(.secondary)
                }
                .padding(32)
            }
        }
        .frame(minWidth: 1024, minHeight: 680)
        .onAppear {
            MacAppDelegate.shared?.onReopenMainWindow = {
                openWindow(id: "main")
                NSApp.activate(ignoringOtherApps: true)
            }
            let coord = coordinator
            MacAppDelegate.shared?.onSystemDidWake = { [weak coord] in
                coord?.handleSystemWake()
            }
            coordinator.bootIfNeeded()
        }
    }
}

struct MacMenuBarContent: View {
    let coordinator: MacRuntimeCoordinator
    @ObservedObject var status: MacMenuBarStatus
    @Environment(\.openWindow) private var openWindow

    private var appVersionLabel: String {
        let shortVer = Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "0.1.0"
        let buildVer = Bundle.main.infoDictionary?["CFBundleVersion"] as? String ?? "1"
        return "OhMyBeni v\(shortVer) (build \(buildVer))"
    }

    var body: some View {
        Text(appVersionLabel)
        Text(status.connectionLabel)
        Text(status.ros2Label)
        Text(status.dshLabel(isProcessRunning: coordinator.isDshProcessRunning))

        Divider()

        Button(status.text("关于 OhMyBeni", "About OhMyBeni")) {
            OhMyBeniAboutPanel.show(status: status)
        }

        Button(status.text("显示主窗口", "Show main window")) {
            showMainWindow()
        }

        Button(status.text("在浏览器中打开", "Open in browser")) {
            coordinator.openInBrowser()
        }
        .disabled(status.dashboardUrl == nil)

        if let shareUrl = status.bestShareUrl {
            Button(status.text("复制局域网地址 (\(shareUrl))", "Copy LAN address (\(shareUrl))")) {
                coordinator.copyLanUrl()
            }
        } else {
            Button(status.text("复制局域网地址", "Copy LAN address")) {
                coordinator.copyLanUrl()
            }
            .disabled(true)
        }

        Divider()

        if status.robotConnected {
            Button(status.text("断开机器人连接", "Disconnect robot")) {
                coordinator.disconnectRobot()
            }
            .disabled(status.httpPort == 0)
        }

        Button(status.text("急停 E-Stop", "Emergency stop")) {
            coordinator.triggerEmergencyStop()
        }
        .keyboardShortcut("e", modifiers: [.command, .shift])
        .disabled(status.httpPort == 0)

        Button(status.text("重启内嵌 DSH", "Restart embedded DSH")) {
            coordinator.restartEmbeddedDsh()
        }
        .disabled(status.httpPort == 0)

        Divider()

        Button(status.text("退出 OhMyBeni", "Quit OhMyBeni")) {
            NSApp.terminate(nil)
        }
        .keyboardShortcut("q", modifiers: [.command])
    }

    private func showMainWindow() {
        NSApp.activate(ignoringOtherApps: true)
        if let existing = NSApp.windows.first(where: { $0.canBecomeMain && $0.title == "OhMyBeni" }) {
            existing.makeKeyAndOrderFront(nil)
        } else {
            openWindow(id: "main")
        }
    }
}

struct MacMenuBarLabel: View {
    @ObservedObject var status: MacMenuBarStatus

    var body: some View {
        Label(
            "OhMyBeni",
            systemImage: status.robotConnected ? "antenna.radiowaves.left.and.right" : "cpu"
        )
    }
}

enum OhMyBeniAboutPanel {
    @MainActor
    static func show(status: MacMenuBarStatus) {
        let shortVer = Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "0.1.0"
        let buildVer = Bundle.main.infoDictionary?["CFBundleVersion"] as? String ?? "1"
        let credits = NSAttributedString(
            string: status.text("MONDO Beni 原生独立控制台\n内置 Rust 守护内核 · 纯 Rust ROS 2 DDS 桥接 · DeepSeek Harness 0.2.2-rc.5 · Apple Silicon VideoToolbox 硬解", "Standalone MONDO Beni console\nRust daemon · Rust ROS 2 DDS bridge · DeepSeek Harness 0.2.2-rc.5 · VideoToolbox decoding on Apple Silicon"),
            attributes: [
                .font: NSFont.systemFont(ofSize: 11.5),
                .foregroundColor: NSColor.secondaryLabelColor,
            ]
        )
        NSApp.activate(ignoringOtherApps: true)
        NSApp.orderFrontStandardAboutPanel(options: [
            .applicationName: "OhMyBeni",
            .applicationVersion: shortVer,
            .version: buildVer,
            .credits: credits,
        ])
    }
}

@main
struct OhMyBeniMacApp: App {
    @NSApplicationDelegateAdaptor(MacAppDelegate.self) var appDelegate
    @StateObject private var coordinator = MacRuntimeCoordinator()

    var body: some Scene {
        WindowGroup("OhMyBeni", id: "main") {
            MacCockpitRootView(coordinator: coordinator)
        }
        .defaultSize(width: 1380, height: 880)
        .commands {
            CommandGroup(replacing: .appInfo) {
                Button(coordinator.menuStatus.text("关于 OhMyBeni", "About OhMyBeni")) {
                    OhMyBeniAboutPanel.show(status: coordinator.menuStatus)
                }
            }
            CommandMenu(coordinator.menuStatus.text("班尼", "Beni")) {
                Button(coordinator.menuStatus.text("断开机器人连接", "Disconnect robot")) {
                    coordinator.disconnectRobot()
                }
                .disabled(coordinator.httpPort == 0 || !coordinator.menuStatus.robotConnected)

                Button(coordinator.menuStatus.text("急停 E-Stop", "Emergency stop")) {
                    coordinator.triggerEmergencyStop()
                }
                .keyboardShortcut("e", modifiers: [.command, .shift])
                .disabled(coordinator.httpPort == 0)

                Divider()

                Button(coordinator.menuStatus.text("刷新驾驶舱", "Reload dashboard")) {
                    coordinator.reloadWebView()
                }
                .keyboardShortcut("r", modifiers: [.command])
                .disabled(coordinator.dashboardUrl == nil)

                Button(coordinator.menuStatus.text("重启内嵌 DSH", "Restart embedded DSH")) {
                    coordinator.restartEmbeddedDsh()
                }
                .disabled(coordinator.httpPort == 0)

                Button(coordinator.menuStatus.text("在浏览器中打开", "Open in browser")) {
                    coordinator.openInBrowser()
                }
                .disabled(coordinator.dashboardUrl == nil)

                Button(coordinator.menuStatus.text("复制局域网地址", "Copy LAN address")) {
                    coordinator.copyLanUrl()
                }
                .disabled(coordinator.bestShareUrl == nil)
            }
        }

        MenuBarExtra {
            MacMenuBarContent(coordinator: coordinator, status: coordinator.menuStatus)
        } label: {
            MacMenuBarLabel(status: coordinator.menuStatus)
        }
        .menuBarExtraStyle(.menu)
    }
}
