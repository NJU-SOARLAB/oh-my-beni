import AVFoundation
import GameController
import SwiftUI
import UIKit
import WebKit
import os.log

struct CockpitWebView: UIViewRepresentable {
    let url: URL
    let onHaptic: (String) -> Void
    let onOrientationLock: (String) -> Void
    let onMicActive: (Bool) -> Void
    let onSetPreferredMic: (String, String) -> Void
    let onSetDeepSeekApiKey: (String) -> Void
    let refreshSystemVoice: () -> SystemVoiceInfo?
    let onSetSystemVoicePrefs: (Bool?, Bool?) -> Void
    let onOpenSettings: () -> Void

    private var systemVoiceJSON: String {
        guard let info = refreshSystemVoice(), let data = try? JSONEncoder().encode(info) else { return "null" }
        return String(decoding: data, as: UTF8.self)
    }

    func makeCoordinator() -> Coordinator {
        Coordinator(self)
    }

    func makeUIView(context: Context) -> WKWebView {
        let config = WKWebViewConfiguration()
        config.allowsInlineMediaPlayback = true
        config.mediaTypesRequiringUserActionForPlayback = []
        config.allowsAirPlayForMediaPlayback = false
        config.websiteDataStore = .default()

        let contentController = WKUserContentController()
        contentController.add(context.coordinator, name: "ohmybeni")

        let shortVer = Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "0.1.0"
        let buildVer = Bundle.main.infoDictionary?["CFBundleVersion"] as? String ?? "1"
        let appVersion = "\(shortVer) (\(buildVer))"
        let osVersion = UIDevice.current.systemVersion
        let hasKey = KeychainStore.hasDeepSeekApiKey() ? "true" : "false"

        // Stored natively: the dashboard origin's port can change between launches (8765 busy ->
        // ephemeral port), which would reset a localStorage flag and replay onboarding every time.
        let onboardingDone = UserDefaults.standard.bool(forKey: "ohmybeni.onboardingDone") ? "true" : "false"
        let audioInputsJson = NativeAudioManager.audioInputsJson()
        let preferredMicJson: String = {
            let uid = UserDefaults.standard.string(forKey: "ohmybeni.preferredMicUid") ?? ""
            let label = UserDefaults.standard.string(forKey: "ohmybeni.preferredMicLabel") ?? ""
            guard !uid.isEmpty || !label.isEmpty,
                  let data = try? JSONSerialization.data(withJSONObject: ["uid": uid, "label": label]),
                  let str = String(data: data, encoding: .utf8)
            else { return "null" }
            return str
        }()

        let bridgeScript = """
        (function() {
          if (window.__OHMYBENI_NATIVE__) return;
          const post = (payload) => {
            try {
              window.webkit?.messageHandlers?.ohmybeni?.postMessage(payload);
            } catch (_) {}
          };
          window.__OHMYBENI_NATIVE__ = {
            platform: "ios",
            appVersion: "\(appVersion)",
            osVersion: "\(osVersion)",
            hasDeepSeekApiKey: \(hasKey),
            onboardingDone: \(onboardingDone),
            systemTtsVoice: \(systemVoiceJSON),
            audioInputs: \(audioInputsJson),
            preferredMic: \(preferredMicJson),
            gamepad: null,
            capabilities: {
              hardwareVideoDecoder: true,
              nativeAudioCapture: true,
              systemTts: true,
              systemAsr: true,
              embeddedDsh: true,
              remoteTunnel: false,
              localRos2: false
            },
            haptic: function(style) {
              post({ type: "haptic", style: String(style || "light") });
            },
            setOrientationLock: function(mode) {
              post({ type: "orientation", mode: String(mode || "auto") });
            },
            setNativeMicActive: function(active) {
              post({ type: "mic", active: Boolean(active) });
              return Promise.resolve(true);
            },
            setPreferredMic: function(pref) {
              const uid = pref && typeof pref.uid === "string" ? pref.uid : "";
              const label = pref && typeof pref.label === "string" ? pref.label : "";
              this.preferredMic = (uid || label) ? { uid, label } : null;
              post({ type: "setPreferredMic", uid, label });
            },
            refreshAudioInputs: function() {
              post({ type: "refreshAudioInputs" });
            },
            setDeepSeekApiKey: function(apiKey) {
              post({ type: "setDeepSeekApiKey", apiKey: String(apiKey || "") });
              this.hasDeepSeekApiKey = Boolean(String(apiKey || "").trim());
              return Promise.resolve(true);
            },
            setSystemVoicePrefs: function(prefs) {
              post({
                type: "setSystemVoicePrefs",
                useSystemTts: typeof prefs?.useSystemTts === "boolean" ? prefs.useSystemTts : null,
                useSystemAsr: typeof prefs?.useSystemAsr === "boolean" ? prefs.useSystemAsr : null
              });
            },
            setOnboardingDone: function() {
              post({ type: "onboardingDone" });
              this.onboardingDone = true;
            },
            openNativeSettings: function() {
              post({ type: "openSettings" });
            }
          };
        })();
        """

        let userScript = WKUserScript(
            source: bridgeScript,
            injectionTime: .atDocumentStart,
            forMainFrameOnly: false
        )
        contentController.addUserScript(userScript)
        config.userContentController = contentController

        let webView = WKWebView(frame: .zero, configuration: config)
        webView.navigationDelegate = context.coordinator
        webView.uiDelegate = context.coordinator
        webView.isOpaque = false
        webView.backgroundColor = UIColor(red: 0.969, green: 0.961, blue: 0.945, alpha: 1.0)
        webView.scrollView.backgroundColor = UIColor(red: 0.969, green: 0.961, blue: 0.945, alpha: 1.0)
        webView.scrollView.bounces = false
        webView.scrollView.contentInsetAdjustmentBehavior = .never
        webView.allowsBackForwardNavigationGestures = false
        #if DEBUG
        if #available(iOS 16.4, *) {
            webView.isInspectable = true
        }
        #endif

        context.coordinator.loadedUrl = url
        context.coordinator.startGamepadBridge(webView: webView)
        context.coordinator.startAudioRouteBridge(webView: webView)
        context.coordinator.loadCockpit(webView, url: url)
        return webView
    }

    func updateUIView(_ webView: WKWebView, context: Context) {
        if context.coordinator.loadedUrl != url {
            context.coordinator.loadCockpit(webView, url: url)
        }
    }

    static func dismantleUIView(_ uiView: WKWebView, coordinator: Coordinator) {
        coordinator.stopAudioRouteBridge()
        coordinator.stopGamepadBridge()
        uiView.configuration.userContentController.removeScriptMessageHandler(forName: "ohmybeni")
        uiView.navigationDelegate = nil
        uiView.uiDelegate = nil
    }

    @MainActor
    final class Coordinator: NSObject, WKScriptMessageHandler, WKNavigationDelegate, WKUIDelegate {
        private let parent: CockpitWebView
        private let logger = Logger(subsystem: "com.soarlab.ohmybeni", category: "WebView")
        var loadedUrl: URL?
        private weak var webView: WKWebView?
        private var gamepadTimer: Timer?
        private var gamepadObservers: [NSObjectProtocol] = []
        private var lastGamepadJson: String = ""
        private var audioRouteObserver: NSObjectProtocol?
        private var lastAudioInputsJson: String = ""

        init(_ parent: CockpitWebView) {
            self.parent = parent
        }

        // MARK: - Cache-safe cockpit loading

        private static let webCacheVersionKey = "ohmybeni.webCacheBundleVersion"
        private var webCachePurgeInFlight = false

        /// Always fetch `index.html` from the embedded daemon, never from WKWebView's HTTP cache
        /// (content-hashed `/assets/*` bundles keep their normal long-lived caching).
        private static func cockpitRequest(_ url: URL) -> URLRequest {
            URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData)
        }

        /// Navigate to the cockpit. On the first load of a new app build, first drop WKWebView's
        /// disk and memory HTTP cache: builds that predate the daemon's `Cache-Control` headers left
        /// a heuristically cached `index.html` behind, which kept showing the previous dashboard.
        /// Cookies and localStorage (theme, language, layout) are deliberately left untouched.
        func loadCockpit(_ webView: WKWebView, url: URL) {
            loadedUrl = url
            // A purge is already running: it loads whatever `loadedUrl` is when it finishes.
            guard !webCachePurgeInFlight else { return }
            let build = Bundle.main.object(forInfoDictionaryKey: "CFBundleVersion") as? String ?? ""
            guard UserDefaults.standard.string(forKey: Self.webCacheVersionKey) != build else {
                webView.load(Self.cockpitRequest(url))
                return
            }
            webCachePurgeInFlight = true
            Task { @MainActor [weak self, weak webView] in
                await WKWebsiteDataStore.default().removeData(
                    ofTypes: [WKWebsiteDataTypeDiskCache, WKWebsiteDataTypeMemoryCache],
                    modifiedSince: .distantPast
                )
                UserDefaults.standard.set(build, forKey: Self.webCacheVersionKey)
                guard let self else { return }
                self.webCachePurgeInFlight = false
                self.logger.info("Purged WKWebView HTTP cache for build \(build, privacy: .public)")
                if let webView, let target = self.loadedUrl {
                    webView.load(Self.cockpitRequest(target))
                }
            }
        }

        func startAudioRouteBridge(webView: WKWebView) {
            stopAudioRouteBridge()
            self.webView = webView
            audioRouteObserver = NotificationCenter.default.addObserver(
                forName: AVAudioSession.routeChangeNotification,
                object: nil,
                queue: .main
            ) { [weak self] _ in
                Task { @MainActor [weak self] in
                    self?.pushAudioInputs(force: true)
                }
            }
            pushAudioInputs(force: true)
        }

        func stopAudioRouteBridge() {
            if let obs = audioRouteObserver {
                NotificationCenter.default.removeObserver(obs)
                audioRouteObserver = nil
            }
        }

        private func pushAudioInputs(force: Bool) {
            guard let webView else { return }
            let json = NativeAudioManager.audioInputsJson()
            if !force && json == lastAudioInputsJson { return }
            lastAudioInputsJson = json
            let js = """
            if(window.__OHMYBENI_NATIVE__){
              window.__OHMYBENI_NATIVE__.audioInputs=\(json);
              window.dispatchEvent(new CustomEvent("ohmybeni:audio-inputs",{detail:window.__OHMYBENI_NATIVE__.audioInputs}));
            }
            """
            webView.evaluateJavaScript(js, completionHandler: nil)
        }

        func startGamepadBridge(webView: WKWebView) {
            stopGamepadBridge()
            self.webView = webView
            let nc = NotificationCenter.default
            let onConnect = nc.addObserver(forName: .GCControllerDidConnect, object: nil, queue: .main) { [weak self] _ in
                Task { @MainActor [weak self] in
                    self?.syncGamepadTimer()
                    self?.pushGamepadState(force: true)
                }
            }
            let onDisconnect = nc.addObserver(forName: .GCControllerDidDisconnect, object: nil, queue: .main) { [weak self] _ in
                Task { @MainActor [weak self] in
                    self?.syncGamepadTimer()
                    self?.pushGamepadState(force: true)
                }
            }
            gamepadObservers = [onConnect, onDisconnect]
            syncGamepadTimer()
            pushGamepadState(force: true)
        }

        func stopGamepadBridge() {
            gamepadTimer?.invalidate()
            gamepadTimer = nil
            let nc = NotificationCenter.default
            for obs in gamepadObservers {
                nc.removeObserver(obs)
            }
            gamepadObservers.removeAll()
        }

        private func syncGamepadTimer() {
            if GCController.controllers().isEmpty {
                gamepadTimer?.invalidate()
                gamepadTimer = nil
                return
            }
            if gamepadTimer == nil {
                gamepadTimer = Timer.scheduledTimer(withTimeInterval: 1.0 / 30.0, repeats: true) { [weak self] _ in
                    Task { @MainActor [weak self] in
                        self?.pushGamepadState(force: false)
                    }
                }
            }
        }

        private func pushGamepadState(force: Bool) {
            guard let webView else { return }
            let payload: [String: Any]
            if let ctrl = GCController.current ?? GCController.controllers().first,
               let gp = ctrl.extendedGamepad {
                let q: (Float) -> Double = { Double((Double($0) * 1000.0).rounded() / 1000.0) }
                payload = [
                    "connected": true,
                    "id": ctrl.vendorName ?? ctrl.productCategory,
                    "source": "native",
                    "lx": q(gp.leftThumbstick.xAxis.value),
                    "ly": q(gp.leftThumbstick.yAxis.value),
                    "rx": q(gp.rightThumbstick.xAxis.value),
                    "ry": q(gp.rightThumbstick.yAxis.value),
                    "lt": q(gp.leftTrigger.value),
                    "rt": q(gp.rightTrigger.value),
                    "a": gp.buttonA.isPressed,
                    "b": gp.buttonB.isPressed,
                    "x": gp.buttonX.isPressed,
                    "y": gp.buttonY.isPressed,
                    "lb": gp.leftShoulder.isPressed,
                    "rb": gp.rightShoulder.isPressed,
                    "dpadUp": gp.dpad.up.isPressed,
                    "dpadDown": gp.dpad.down.isPressed,
                    "dpadLeft": gp.dpad.left.isPressed,
                    "dpadRight": gp.dpad.right.isPressed,
                    "menu": gp.buttonMenu.isPressed,
                ]
            } else {
                payload = ["connected": false, "id": "", "source": "native"]
            }
            guard let data = try? JSONSerialization.data(withJSONObject: payload),
                  let json = String(data: data, encoding: .utf8) else { return }
            if !force && json == lastGamepadJson { return }
            lastGamepadJson = json
            webView.evaluateJavaScript(
                "if(window.__OHMYBENI_NATIVE__){window.__OHMYBENI_NATIVE__.gamepad=\(json);}",
                completionHandler: nil
            )
        }

        func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
            // A language switch reloads the cockpit in the existing web view.
            webView.evaluateJavaScript(
                "if(window.__OHMYBENI_NATIVE__){window.__OHMYBENI_NATIVE__.systemTtsVoice=\(parent.systemVoiceJSON);}",
                completionHandler: nil
            )
            pushGamepadState(force: true)
            pushAudioInputs(force: true)
        }

        func userContentController(
            _ userContentController: WKUserContentController,
            didReceive message: WKScriptMessage
        ) {
            guard message.name == "ohmybeni", let dict = message.body as? [String: Any] else { return }
            let type = dict["type"] as? String ?? ""
            switch type {
            case "haptic":
                parent.onHaptic(dict["style"] as? String ?? "light")
            case "orientation":
                parent.onOrientationLock(dict["mode"] as? String ?? "auto")
            case "mic":
                parent.onMicActive(dict["active"] as? Bool ?? false)
            case "setPreferredMic":
                let uid = dict["uid"] as? String ?? ""
                let label = dict["label"] as? String ?? ""
                parent.onSetPreferredMic(uid, label)
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.15) { [weak self] in
                    self?.pushAudioInputs(force: true)
                }
            case "refreshAudioInputs":
                pushAudioInputs(force: true)
            case "setDeepSeekApiKey":
                parent.onSetDeepSeekApiKey(dict["apiKey"] as? String ?? "")
            case "setSystemVoicePrefs":
                let tts = dict["useSystemTts"] as? Bool
                let asr = dict["useSystemAsr"] as? Bool
                parent.onSetSystemVoicePrefs(tts, asr)
            case "onboardingDone":
                UserDefaults.standard.set(true, forKey: "ohmybeni.onboardingDone")
            case "openSettings":
                parent.onOpenSettings()
            default:
                break
            }
        }

        func webView(
            _ webView: WKWebView,
            requestMediaCapturePermissionFor origin: WKSecurityOrigin,
            initiatedByFrame frame: WKFrameInfo,
            type: WKMediaCaptureType,
            decisionHandler: @escaping @MainActor (WKPermissionDecision) -> Void
        ) {
            if origin.host == "127.0.0.1" || origin.host == "localhost" {
                decisionHandler(.grant)
            } else {
                decisionHandler(.prompt)
            }
        }

        func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
            logger.error("WebView navigation error: \(error.localizedDescription, privacy: .public)")
        }

        func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
            logger.error("WebView provisional navigation error: \(error.localizedDescription, privacy: .public)")
            // Retry cleanly once after 400ms if local server was still finishing warm-up
            let target = loadedUrl
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.4) { [weak webView] in
                if let target, let webView, webView.url == nil {
                    webView.load(Self.cockpitRequest(target))
                }
            }
        }

        func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
            logger.error("WKWebView WebContent process terminated; reloading local cockpit")
            if let target = loadedUrl {
                webView.load(Self.cockpitRequest(target))
            } else {
                webView.reloadFromOrigin()
            }
        }
    }
}
