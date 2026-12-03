import AppKit
import Darwin
import Foundation
import os.log

/// Thread-safe, one-shot shutdown coordinator shared between `NSApplicationDelegate`
/// (`applicationWillTerminate`) and POSIX signal handlers (`SIGINT` / `SIGTERM`),
/// ensuring zero orphan bundled Node DSH processes or leaked Rust runtimes on quit.
final class MacShutdownRegistry: @unchecked Sendable {
    static let shared = MacShutdownRegistry()

    private let lock = NSLock()
    private var handler: (@Sendable () -> Void)?
    private var didRun = false

    func register(_ handler: @escaping @Sendable () -> Void) {
        lock.lock()
        self.handler = handler
        lock.unlock()
    }

    func performShutdownOnce() {
        lock.lock()
        guard !didRun else {
            lock.unlock()
            return
        }
        didRun = true
        let fn = handler
        lock.unlock()

        fn?()
    }
}

@MainActor
final class MacAppDelegate: NSObject, NSApplicationDelegate {
    static weak var shared: MacAppDelegate?

    private let logger = Logger(subsystem: "com.soarlab.ohmybeni.macos", category: "AppDelegate")
    private var sigTermSource: DispatchSourceSignal?
    private var sigIntSource: DispatchSourceSignal?
    private var appNapActivity: NSObjectProtocol?
    private var wakeObserver: NSObjectProtocol?
    var onReopenMainWindow: (() -> Void)?
    var onSystemDidWake: (() -> Void)?

    func applicationDidFinishLaunching(_ notification: Notification) {
        MacAppDelegate.shared = self
        NSApp.setActivationPolicy(.regular)
        // Prevent macOS App Nap from throttling live WebSocket/MJPEG/ROS 2 timers while occluded
        appNapActivity = ProcessInfo.processInfo.beginActivity(
            options: [.userInitiatedAllowingIdleSystemSleep],
            reason: "OhMyBeni real-time robotics telemetry, ROS 2 DDS bridge, and live video stream"
        )
        wakeObserver = NSWorkspace.shared.notificationCenter.addObserver(
            forName: NSWorkspace.didWakeNotification,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated {
                self?.onSystemDidWake?()
            }
        }
        installSignalHandlers()
        NSApp.activate(ignoringOtherApps: true)
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        // Keep MenuBarExtra + embedded daemon/ROS 2/DSH running when the window is closed;
        // user can reopen from Dock or MenuBarExtra, or quit explicitly via Cmd+Q / MenuBar Quit.
        false
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        if !flag {
            onReopenMainWindow?()
        }
        NSApp.activate(ignoringOtherApps: true)
        return true
    }

    func applicationWillTerminate(_ notification: Notification) {
        logger.info("OhMyBeni terminating — cleaning up embedded Node DSH and Rust daemon...")
        if let wakeObserver {
            NSWorkspace.shared.notificationCenter.removeObserver(wakeObserver)
            self.wakeObserver = nil
        }
        if let appNapActivity {
            ProcessInfo.processInfo.endActivity(appNapActivity)
            self.appNapActivity = nil
        }
        MacShutdownRegistry.shared.performShutdownOnce()
    }

    private func installSignalHandlers() {
        let signalQueue = DispatchQueue(label: "com.soarlab.ohmybeni.macos.signals", qos: .userInitiated)
        let log = self.logger

        signal(SIGTERM, SIG_IGN)
        let termSrc = DispatchSource.makeSignalSource(signal: SIGTERM, queue: signalQueue)
        termSrc.setEventHandler {
            log.notice("Received SIGTERM — stopping embedded Node DSH and BeniMobile cleanly...")
            MacShutdownRegistry.shared.performShutdownOnce()
            Darwin.exit(0)
        }
        termSrc.resume()
        self.sigTermSource = termSrc

        signal(SIGINT, SIG_IGN)
        let intSrc = DispatchSource.makeSignalSource(signal: SIGINT, queue: signalQueue)
        intSrc.setEventHandler {
            log.notice("Received SIGINT — stopping embedded Node DSH and BeniMobile cleanly...")
            MacShutdownRegistry.shared.performShutdownOnce()
            Darwin.exit(0)
        }
        intSrc.resume()
        self.sigIntSource = intSrc
    }
}
