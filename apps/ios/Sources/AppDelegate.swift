import UIKit
import os.log

@MainActor
final class AppDelegate: NSObject, UIApplicationDelegate {
    static weak var shared: AppDelegate?
    private let logger = Logger(subsystem: "com.soarlab.ohmybeni", category: "AppDelegate")

    var orientationLock: UIInterfaceOrientationMask = .all
    var onDidEnterBackground: (() -> Void)?
    var onWillEnterForeground: (() -> Void)?

    func application(
        _ application: UIApplication,
        didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]? = nil
    ) -> Bool {
        AppDelegate.shared = self
        return true
    }

    func application(
        _ application: UIApplication,
        supportedInterfaceOrientationsFor window: UIWindow?
    ) -> UIInterfaceOrientationMask {
        orientationLock
    }

    func applicationDidEnterBackground(_ application: UIApplication) {
        onDidEnterBackground?()
    }

    func applicationWillEnterForeground(_ application: UIApplication) {
        onWillEnterForeground?()
    }

    func setOrientationLock(mode: String) {
        let mask: UIInterfaceOrientationMask
        switch mode {
        case "landscape":
            mask = .landscape
        case "portrait":
            mask = .portrait
        default:
            mask = .all
        }
        orientationLock = mask

        guard let scene = UIApplication.shared.connectedScenes.first(where: { $0.activationState == .foregroundActive }) as? UIWindowScene
            ?? UIApplication.shared.connectedScenes.first as? UIWindowScene
        else { return }

        let prefs = UIWindowScene.GeometryPreferences.iOS(interfaceOrientations: mask)
        scene.requestGeometryUpdate(prefs) { [weak self] err in
            self?.logger.debug("Geometry orientation update (\(mode, privacy: .public)): \(err.localizedDescription, privacy: .public)")
        }

        if let rootVC = scene.windows.first(where: { $0.isKeyWindow })?.rootViewController
            ?? scene.windows.first?.rootViewController
        {
            rootVC.setNeedsUpdateOfSupportedInterfaceOrientations()
        }
    }
}
