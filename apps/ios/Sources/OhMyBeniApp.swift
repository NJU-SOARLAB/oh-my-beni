import SwiftUI
import UIKit
import os.log

@MainActor
final class BeniRuntimeCoordinator: ObservableObject {
    @Published var dashboardUrl: URL?
    @Published var startupError: String?
    @Published var statusMessage: String = "正在启动本机 Beni 内核与 DeepSeek Harness…"

    private let logger = Logger(subsystem: "com.soarlab.ohmybeni", category: "Coordinator")
    private let audioManager = NativeAudioManager()
    private lazy var daemonBridge = BeniDaemonBridge(audioManager: audioManager)
    private let dshRuntime = EmbeddedDshRuntime()
    private let localNetwork = LocalNetworkPermission()
    private var booted = false

    func bootIfNeeded() {
        guard !booted else { return }
        booted = true

        // Hook iOS lifecycle safety transitions (zero drive sticks on background!)
        AppDelegate.shared?.onDidEnterBackground = { [weak self] in
            self?.daemonBridge.onLifecycle(.background)
        }
        AppDelegate.shared?.onWillEnterForeground = { [weak self] in
            self?.daemonBridge.onLifecycle(.foreground)
        }

        localNetwork.primePermission()
        audioManager.configureAudioSession(active: true)

        guard let stagedRoot = Bundle.main.resourceURL?.appendingPathComponent("staged", isDirectory: true) else {
            startupError = "未找到内置资源目录 staged/"
            return
        }
        let staticDir = stagedRoot.appendingPathComponent("dashboard-dist", isDirectory: true)
        let dshBootScript = stagedRoot
            .appendingPathComponent("dsh-mobile-runtime", isDirectory: true)
            .appendingPathComponent("src", isDirectory: true)
            .appendingPathComponent("mobile-dsh-boot.mjs")
        let bundledSoul = stagedRoot.appendingPathComponent("SOUL.md")

        let bridge = self.daemonBridge
        let dsh = self.dshRuntime
        let logger = self.logger

        Task.detached(priority: .userInitiated) {
            do {
                let port = try bridge.start(staticDir: staticDir, bundledSoulUrl: bundledSoul)
                let url = URL(string: "http://127.0.0.1:\(port)/")

                // Launch real slim DeepSeek Harness (`NodeMobile --jitless`) on background thread
                if FileManager.default.fileExists(atPath: dshBootScript.path),
                   let env = bridge.fetchDshEnv()
                {
                    let dshHome = bridge.dataDir.appendingPathComponent("dsh-home", isDirectory: true)
                    let soulPath = bridge.dataDir.appendingPathComponent("SOUL.md").path
                    dsh.startIfNeeded(
                        bootScriptUrl: dshBootScript,
                        dshHomeDir: dshHome,
                        soulPath: soulPath,
                        env: env
                    )
                } else {
                    logger.warning("Embedded DSH boot script not found at \(dshBootScript.path, privacy: .public)")
                }

                await MainActor.run {
                    self.dashboardUrl = url
                }
            } catch {
                logger.error("Failed to boot BeniMobile daemon: \(error.localizedDescription, privacy: .public)")
                await MainActor.run {
                    self.startupError = error.localizedDescription
                }
            }
        }
    }

    func triggerHaptic(_ style: String) {
        switch style {
        case "error":
            UINotificationFeedbackGenerator().notificationOccurred(.error)
        case "warning":
            UINotificationFeedbackGenerator().notificationOccurred(.warning)
        case "heavy":
            UIImpactFeedbackGenerator(style: .heavy).impactOccurred()
        case "medium":
            UIImpactFeedbackGenerator(style: .medium).impactOccurred()
        default:
            UIImpactFeedbackGenerator(style: .light).impactOccurred()
        }
    }

    func setOrientationLock(_ mode: String) {
        AppDelegate.shared?.setOrientationLock(mode: mode)
    }

    func setMicActive(_ active: Bool) {
        audioManager.configureAudioSession(active: true)
    }

    func setPreferredMic(uid: String, label: String) {
        audioManager.applyPreferredInput(uid: uid, label: label)
    }

    func saveDeepSeekApiKey(_ key: String) {
        let trimmed = key.trimmingCharacters(in: .whitespacesAndNewlines)
        _ = KeychainStore.saveDeepSeekApiKey(trimmed)
        if trimmed.isEmpty {
            unsetenv("DEEPSEEK_API_KEY")
        } else {
            setenv("DEEPSEEK_API_KEY", trimmed, 1)
        }
    }

    func setSystemVoicePrefs(useSystemTts: Bool?, useSystemAsr: Bool?) {
        daemonBridge.setSystemVoicePrefs(useSystemTts: useSystemTts, useSystemAsr: useSystemAsr)
    }

    func openSystemSettings() {
        if let url = URL(string: UIApplication.openSettingsURLString) {
            UIApplication.shared.open(url)
        }
    }
}

struct CockpitRootView: View {
    @ObservedObject var coordinator: BeniRuntimeCoordinator

    var body: some View {
        ZStack {
            Color(red: 0.969, green: 0.961, blue: 0.945)
                .ignoresSafeArea()

            if let url = coordinator.dashboardUrl {
                CockpitWebView(
                    url: url,
                    onHaptic: { coordinator.triggerHaptic($0) },
                    onOrientationLock: { coordinator.setOrientationLock($0) },
                    onMicActive: { coordinator.setMicActive($0) },
                    onSetPreferredMic: { coordinator.setPreferredMic(uid: $0, label: $1) },
                    onSetDeepSeekApiKey: { coordinator.saveDeepSeekApiKey($0) },
                    onSetSystemVoicePrefs: { coordinator.setSystemVoicePrefs(useSystemTts: $0, useSystemAsr: $1) },
                    onOpenSettings: { coordinator.openSystemSettings() }
                )
                .ignoresSafeArea()
            } else if let error = coordinator.startupError {
                VStack(spacing: 14) {
                    Image(systemName: "exclamationmark.triangle.fill")
                        .font(.system(size: 36))
                        .foregroundStyle(Color(red: 0.85, green: 0.37, blue: 0.22))
                    Text("OhMyBeni 内核启动失败")
                        .font(.headline)
                    Text(error)
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.center)
                        .padding(.horizontal, 28)
                }
            } else {
                VStack(spacing: 14) {
                    ProgressView()
                        .controlSize(.large)
                        .tint(Color(red: 0.85, green: 0.37, blue: 0.22))
                    Text("OhMyBeni")
                        .font(.title3.weight(.semibold))
                    Text(coordinator.statusMessage)
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                }
            }
        }
        .onAppear {
            coordinator.bootIfNeeded()
        }
    }
}

@main
struct OhMyBeniApp: App {
    @UIApplicationDelegateAdaptor(AppDelegate.self) var appDelegate
    @StateObject private var coordinator = BeniRuntimeCoordinator()

    var body: some Scene {
        WindowGroup {
            CockpitRootView(coordinator: coordinator)
        }
    }
}
