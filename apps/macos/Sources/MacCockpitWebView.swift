import AppKit
import GameController
import SwiftUI
import WebKit
import os.log

struct MacCockpitWebView: NSViewRepresentable {
    let url: URL
    let reloadNonce: Int
    let onHaptic: (String) -> Void
    let onMicActive: (Bool) -> Void
    let onSetDeepSeekApiKey: (String) -> Void
    let refreshSystemVoice: () -> MacSystemVoiceInfo?
    let onSetSystemVoicePrefs: (Bool?, Bool?) -> Void
    let onOpenSettings: () -> Void

    private var systemVoiceJSON: String {
        guard let info = refreshSystemVoice(), let data = try? JSONEncoder().encode(info) else { return "null" }
        return String(decoding: data, as: UTF8.self)
    }

    func makeCoordinator() -> Coordinator {
        Coordinator(self)
    }

    // Import only on the local cockpit origin. The port is assigned by the embedded daemon.
    private static let personalSamplesKey = "ohmybeni.personalWakeTemplates"

    private static func refreshPersonalSamples(_ controller: WKUserContentController, url: URL) {
        let bridge = controller.userScripts.first
        controller.removeAllUserScripts()
        if let bridge { controller.addUserScript(bridge) }
        guard url.scheme == "http", url.host == "127.0.0.1", let port = url.port,
              let samples = UserDefaults.standard.array(forKey: personalSamplesKey),
              !samples.isEmpty,
              let json = try? JSONSerialization.data(withJSONObject: samples) else { return }
        let script = """
        (() => {
          if (location.origin !== "http://127.0.0.1:\(port)") return;
          const bridge = window.__OHMYBENI_NATIVE__;
          if (!bridge) return;
          const bytes = Uint8Array.from(atob("\(json.base64EncodedString())"), c => c.charCodeAt(0));
          bridge.personalWakeTemplates = JSON.parse(new TextDecoder().decode(bytes));
          bridge.forgetPersonalWakeTemplates = ids => {
            bridge.personalWakeTemplates = bridge.personalWakeTemplates.filter(t => !ids.includes(t.id));
            window.webkit.messageHandlers.ohmybeni.postMessage({ type: "forgetPersonalWakeTemplates", ids });
          };
        })();
        """
        controller.addUserScript(WKUserScript(source: script, injectionTime: .atDocumentStart, forMainFrameOnly: true))
    }

    func makeNSView(context: Context) -> WKWebView {
        let config = WKWebViewConfiguration()
        config.mediaTypesRequiringUserActionForPlayback = []
        config.websiteDataStore = .default()
        config.preferences.isElementFullscreenEnabled = true

        let contentController = WKUserContentController()
        contentController.add(context.coordinator, name: "ohmybeni")

        let shortVer = Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "0.1.0"
        let buildVer = Bundle.main.infoDictionary?["CFBundleVersion"] as? String ?? "1"
        let appVersion = "\(shortVer) (\(buildVer))"
        let osVer = ProcessInfo.processInfo.operatingSystemVersion
        let osVersion = "\(osVer.majorVersion).\(osVer.minorVersion).\(osVer.patchVersion)"
        let hasKey = MacKeychainStore.hasDeepSeekApiKey() ? "true" : "false"

        // Stored natively: the dashboard origin's port can change between launches (8765 busy ->
        // ephemeral port), which would reset a localStorage flag and replay onboarding every time.
        let onboardingDone = UserDefaults.standard.bool(forKey: "ohmybeni.onboardingDone") ? "true" : "false"
        let audioInputsJson = MacAudioInputMonitor.audioInputsJson()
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
            platform: "macos",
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
              localRos2: true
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
        Self.refreshPersonalSamples(contentController, url: url)
        config.userContentController = contentController

        let webView = WKWebView(frame: .zero, configuration: config)
        webView.navigationDelegate = context.coordinator
        webView.uiDelegate = context.coordinator
        webView.allowsBackForwardNavigationGestures = false
        webView.allowsMagnification = false
        webView.setValue(false, forKey: "drawsBackground")
        #if DEBUG
        webView.isInspectable = true
        #endif

        context.coordinator.loadedUrl = url
        context.coordinator.lastReloadNonce = reloadNonce
        context.coordinator.startGamepadBridge(webView: webView)
        context.coordinator.startAudioInputBridge(webView: webView)
        context.coordinator.loadCockpit(webView, url: url)
        return webView
    }

    func updateNSView(_ webView: WKWebView, context: Context) {
        context.coordinator.parent = self
        if context.coordinator.loadedUrl != url {
            Self.refreshPersonalSamples(webView.configuration.userContentController, url: url)
            context.coordinator.lastReloadNonce = reloadNonce
            context.coordinator.loadCockpit(webView, url: url)
        } else if context.coordinator.lastReloadNonce != reloadNonce {
            context.coordinator.lastReloadNonce = reloadNonce
            context.coordinator.reloadCockpit(webView)
        }
    }

    static func dismantleNSView(_ nsView: WKWebView, coordinator: Coordinator) {
        coordinator.stopAudioInputBridge()
        coordinator.stopGamepadBridge()
        nsView.configuration.userContentController.removeScriptMessageHandler(forName: "ohmybeni")
        nsView.navigationDelegate = nil
        nsView.uiDelegate = nil
    }

    @MainActor
    final class Coordinator: NSObject, WKScriptMessageHandler, WKNavigationDelegate, WKUIDelegate {
        var parent: MacCockpitWebView
        private let logger = Logger(subsystem: "com.soarlab.ohmybeni.macos", category: "WebView")
        var loadedUrl: URL?
        var lastReloadNonce: Int = 0
        private weak var webView: WKWebView?
        private var gamepadTimer: Timer?
        private var gamepadObservers: [NSObjectProtocol] = []
        private var lastGamepadJson: String = ""
        private let audioInputMonitor = MacAudioInputMonitor()
        private var wakeAudioObserver: NSObjectProtocol?
        private var lastAudioInputsJson: String = ""

        init(_ parent: MacCockpitWebView) {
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

        /// Manual reload: bypass the HTTP cache for the document and its subresources.
        func reloadCockpit(_ webView: WKWebView) {
            guard !webCachePurgeInFlight else { return }
            if webView.url == nil, let target = loadedUrl {
                webView.load(Self.cockpitRequest(target))
            } else {
                webView.reloadFromOrigin()
            }
        }

        // MARK: - Native CoreAudio Input Monitor Bridge (Bluetooth / USB / Built-in Mics)

        func startAudioInputBridge(webView: WKWebView) {
            stopAudioInputBridge()
            self.webView = webView
            audioInputMonitor.start { [weak self] devices in
                let json = MacAudioInputMonitor.audioInputsJson(from: devices)
                Task { @MainActor [weak self] in
                    self?.pushAudioInputs(json: json, force: false)
                }
            }
            wakeAudioObserver = NSWorkspace.shared.notificationCenter.addObserver(
                forName: NSWorkspace.didWakeNotification,
                object: nil,
                queue: .main
            ) { [weak self] _ in
                Task { @MainActor [weak self] in
                    self?.audioInputMonitor.refreshNow()
                }
            }
        }

        func stopAudioInputBridge() {
            audioInputMonitor.stop()
            if let obs = wakeAudioObserver {
                NSWorkspace.shared.notificationCenter.removeObserver(obs)
                wakeAudioObserver = nil
            }
        }

        private func pushAudioInputs(json: String, force: Bool) {
            guard let webView else { return }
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

        // MARK: - Native GameController.framework Bridge (Bluetooth / USB Gamepads)

        func startGamepadBridge(webView: WKWebView) {
            self.webView = webView
            stopGamepadBridge()
            self.webView = webView
            GCController.shouldMonitorBackgroundEvents = false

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
            pushAudioInputs(json: MacAudioInputMonitor.audioInputsJson(), force: true)
            let uid = UserDefaults.standard.string(forKey: "ohmybeni.preferredMicUid") ?? ""
            let label = UserDefaults.standard.string(forKey: "ohmybeni.preferredMicLabel") ?? ""
            let prefJson: String = {
                guard !uid.isEmpty || !label.isEmpty,
                      let data = try? JSONSerialization.data(withJSONObject: ["uid": uid, "label": label]),
                      let str = String(data: data, encoding: .utf8)
                else { return "null" }
                return str
            }()
            webView.evaluateJavaScript(
                "if(window.__OHMYBENI_NATIVE__){window.__OHMYBENI_NATIVE__.preferredMic=\(prefJson);}",
                completionHandler: nil
            )
        }

        // MARK: - WKScriptMessageHandler

        func userContentController(
            _ userContentController: WKUserContentController,
            didReceive message: WKScriptMessage
        ) {
            guard message.name == "ohmybeni", let dict = message.body as? [String: Any] else { return }
            let type = dict["type"] as? String ?? ""
            switch type {
            case "haptic":
                parent.onHaptic(dict["style"] as? String ?? "light")
            case "mic":
                parent.onMicActive(dict["active"] as? Bool ?? false)
            case "setPreferredMic":
                let uid = (dict["uid"] as? String ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
                let label = (dict["label"] as? String ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
                if uid.isEmpty && label.isEmpty {
                    UserDefaults.standard.removeObject(forKey: "ohmybeni.preferredMicUid")
                    UserDefaults.standard.removeObject(forKey: "ohmybeni.preferredMicLabel")
                } else {
                    UserDefaults.standard.set(uid, forKey: "ohmybeni.preferredMicUid")
                    UserDefaults.standard.set(label, forKey: "ohmybeni.preferredMicLabel")
                }
            case "refreshAudioInputs":
                pushAudioInputs(json: MacAudioInputMonitor.audioInputsJson(), force: true)
            case "setDeepSeekApiKey":
                parent.onSetDeepSeekApiKey(dict["apiKey"] as? String ?? "")
            case "setSystemVoicePrefs":
                let tts = dict["useSystemTts"] as? Bool
                let asr = dict["useSystemAsr"] as? Bool
                parent.onSetSystemVoicePrefs(tts, asr)
            case "forgetPersonalWakeTemplates":
                let origin = message.frameInfo.securityOrigin
                guard message.frameInfo.isMainFrame, origin.protocol == "http",
                      origin.host == "127.0.0.1", origin.port == parent.url.port,
                      let ids = dict["ids"] as? [String],
                      let saved = UserDefaults.standard.array(forKey: MacCockpitWebView.personalSamplesKey) as? [[String: Any]]
                else { return }
                let remaining = saved.filter { !ids.contains($0["id"] as? String ?? "") }
                UserDefaults.standard.set(remaining, forKey: MacCockpitWebView.personalSamplesKey)
                MacCockpitWebView.refreshPersonalSamples(userContentController, url: parent.url)
            case "onboardingDone":
                UserDefaults.standard.set(true, forKey: "ohmybeni.onboardingDone")
            case "openSettings":
                parent.onOpenSettings()
            default:
                break
            }
        }

        // MARK: - WKUIDelegate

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

        func webView(
            _ webView: WKWebView,
            createWebViewWith configuration: WKWebViewConfiguration,
            for navigationAction: WKNavigationAction,
            windowFeatures: WKWindowFeatures
        ) -> WKWebView? {
            if let targetUrl = navigationAction.request.url {
                NSWorkspace.shared.open(targetUrl)
            }
            return nil
        }

        func webView(
            _ webView: WKWebView,
            runOpenPanelWith parameters: WKOpenPanelParameters,
            initiatedByFrame frame: WKFrameInfo,
            completionHandler: @escaping @MainActor ([URL]?) -> Void
        ) {
            let panel = NSOpenPanel()
            panel.canChooseFiles = true
            panel.canChooseDirectories = parameters.allowsDirectories
            panel.allowsMultipleSelection = parameters.allowsMultipleSelection
            panel.resolvesAliases = true

            if let window = webView.window {
                panel.beginSheetModal(for: window) { response in
                    completionHandler(response == .OK ? panel.urls : nil)
                }
            } else {
                panel.begin { response in
                    completionHandler(response == .OK ? panel.urls : nil)
                }
            }
        }

        func webView(
            _ webView: WKWebView,
            runJavaScriptAlertPanelWithMessage message: String,
            initiatedByFrame frame: WKFrameInfo,
            completionHandler: @escaping @MainActor () -> Void
        ) {
            let alert = NSAlert()
            alert.messageText = "OhMyBeni"
            alert.informativeText = message
            alert.alertStyle = .informational
            alert.addButton(withTitle: "确定")
            if let window = webView.window {
                alert.beginSheetModal(for: window) { _ in completionHandler() }
            } else {
                alert.runModal()
                completionHandler()
            }
        }

        func webView(
            _ webView: WKWebView,
            runJavaScriptConfirmPanelWithMessage message: String,
            initiatedByFrame frame: WKFrameInfo,
            completionHandler: @escaping @MainActor (Bool) -> Void
        ) {
            let alert = NSAlert()
            alert.messageText = "OhMyBeni"
            alert.informativeText = message
            alert.alertStyle = .informational
            alert.addButton(withTitle: "确定")
            alert.addButton(withTitle: "取消")
            if let window = webView.window {
                alert.beginSheetModal(for: window) { resp in
                    completionHandler(resp == .alertFirstButtonReturn)
                }
            } else {
                let resp = alert.runModal()
                completionHandler(resp == .alertFirstButtonReturn)
            }
        }

        func webView(
            _ webView: WKWebView,
            runJavaScriptTextInputPanelWithPrompt prompt: String,
            defaultText: String?,
            initiatedByFrame frame: WKFrameInfo,
            completionHandler: @escaping @MainActor (String?) -> Void
        ) {
            let alert = NSAlert()
            alert.messageText = "OhMyBeni"
            alert.informativeText = prompt
            alert.alertStyle = .informational
            alert.addButton(withTitle: "确定")
            alert.addButton(withTitle: "取消")
            let input = NSTextField(frame: NSRect(x: 0, y: 0, width: 280, height: 24))
            input.stringValue = defaultText ?? ""
            alert.accessoryView = input
            if let window = webView.window {
                alert.beginSheetModal(for: window) { resp in
                    completionHandler(resp == .alertFirstButtonReturn ? input.stringValue : nil)
                }
            } else {
                let resp = alert.runModal()
                completionHandler(resp == .alertFirstButtonReturn ? input.stringValue : nil)
            }
        }

        // MARK: - WKNavigationDelegate

        func webView(
            _ webView: WKWebView,
            decidePolicyFor navigationAction: WKNavigationAction,
            decisionHandler: @escaping @MainActor (WKNavigationActionPolicy) -> Void
        ) {
            if navigationAction.navigationType == .linkActivated,
               let url = navigationAction.request.url,
               let host = url.host,
               host != "127.0.0.1" && host != "localhost" && (url.scheme == "http" || url.scheme == "https")
            {
                NSWorkspace.shared.open(url)
                decisionHandler(.cancel)
                return
            }
            decisionHandler(.allow)
        }

        func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
            logger.error("WebView navigation error: \(error.localizedDescription, privacy: .public)")
        }

        func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
            logger.error("WebView provisional navigation error: \(error.localizedDescription, privacy: .public)")
            let target = loadedUrl
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.4) { [weak webView] in
                if let target, let webView, webView.url == nil {
                    webView.load(Self.cockpitRequest(target))
                }
            }
        }

        func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
            logger.warning("WebView WebContent process terminated — reloading cockpit cleanly")
            if let target = loadedUrl {
                webView.load(Self.cockpitRequest(target))
            } else {
                webView.reloadFromOrigin()
            }
        }
    }
}
