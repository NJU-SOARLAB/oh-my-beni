import Foundation
import Network
import os.log

/// Triggers the iOS Local Network permission prompt early on app launch so LAN connections
/// to Beni (`192.168.x.x:1024`) succeed smoothly without silent timeout blocks.
final class LocalNetworkPermission: @unchecked Sendable {
    private let logger = Logger(subsystem: "com.soarlab.ohmybeni", category: "LocalNetwork")
    private var browser: NWBrowser?

    func primePermission() {
        guard browser == nil else { return }
        let params = NWParameters()
        params.includePeerToPeer = true
        let descriptor = NWBrowser.Descriptor.bonjour(type: "_ohmybeni._tcp", domain: "local.")
        let b = NWBrowser(for: descriptor, using: params)
        b.stateUpdateHandler = { [weak self] state in
            switch state {
            case .ready:
                self?.logger.info("Local network browser ready")
            case .waiting(let err):
                self?.logger.notice("Local network waiting: \(err.localizedDescription, privacy: .public)")
            case .failed(let err):
                self?.logger.error("Local network browser failed: \(err.localizedDescription, privacy: .public)")
            default:
                break
            }
        }
        b.start(queue: DispatchQueue(label: "com.soarlab.ohmybeni.localnet"))
        self.browser = b

        // Stop the temporary browse probe after a short window to save battery.
        DispatchQueue.global(qos: .utility).asyncAfter(deadline: .now() + 3.0) { [weak self] in
            self?.stop()
        }
    }

    func stop() {
        browser?.cancel()
        browser = nil
    }
}
