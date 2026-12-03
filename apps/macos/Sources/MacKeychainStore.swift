import Foundation
import os.log

/// Local 0600-permission secret storage for sensitive tokens on macOS (DeepSeek API key).
///
/// Uses `~/Library/Application Support/OhMyBeni/secrets/deepseek_api_key.json` (matching
/// `beni_pairing.json` and `bailian_realtime.json`) instead of the legacy login Keychain,
/// because ad-hoc signed macOS builds change CDHash on every rebuild and would otherwise
/// trigger a macOS Keychain authorization prompt on every launch.
enum MacKeychainStore {
    private static let logger = Logger(subsystem: "com.soarlab.ohmybeni.macos", category: "SecretStore")
    private static let deepSeekKeyAccount = "deepseek_api_key"
    private static let lock = NSLock()

    private static var secretsDir: URL {
        let appSupport = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? FileManager.default.temporaryDirectory
        return appSupport
            .appendingPathComponent("OhMyBeni", isDirectory: true)
            .appendingPathComponent("secrets", isDirectory: true)
    }

    private static var storeFileUrl: URL {
        secretsDir.appendingPathComponent("deepseek_api_key.json", isDirectory: false)
    }

    private static func loadDictionary() -> [String: String] {
        guard let data = try? Data(contentsOf: storeFileUrl),
              let dict = try? JSONDecoder().decode([String: String].self, from: data)
        else {
            return [:]
        }
        return dict
    }

    private static func writeDictionary(_ dict: [String: String]) -> Bool {
        let fm = FileManager.default
        do {
            try fm.createDirectory(
                at: secretsDir,
                withIntermediateDirectories: true,
                attributes: [.posixPermissions: NSNumber(value: Int16(0o700))]
            )
            if dict.isEmpty {
                if fm.fileExists(atPath: storeFileUrl.path) {
                    try fm.removeItem(at: storeFileUrl)
                }
                return true
            }
            let encoder = JSONEncoder()
            encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
            let data = try encoder.encode(dict)
            try data.write(to: storeFileUrl, options: [.atomic])
            try fm.setAttributes(
                [.posixPermissions: NSNumber(value: Int16(0o600))],
                ofItemAtPath: storeFileUrl.path
            )
            return true
        } catch {
            logger.error("Failed to persist secret file: \(error.localizedDescription, privacy: .public)")
            return false
        }
    }

    static func saveString(_ value: String, account: String) -> Bool {
        lock.lock()
        defer { lock.unlock() }

        let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)
        var dict = loadDictionary()
        if trimmed.isEmpty {
            dict.removeValue(forKey: account)
        } else {
            dict[account] = trimmed
        }
        return writeDictionary(dict)
    }

    static func readString(account: String) -> String? {
        lock.lock()
        defer { lock.unlock() }

        let dict = loadDictionary()
        guard let value = dict[account]?.trimmingCharacters(in: .whitespacesAndNewlines),
              !value.isEmpty
        else {
            return nil
        }
        return value
    }

    @discardableResult
    static func saveDeepSeekApiKey(_ key: String) -> Bool {
        let ok = saveString(key, account: deepSeekKeyAccount)
        if ok {
            let trimmed = key.trimmingCharacters(in: .whitespacesAndNewlines)
            if trimmed.isEmpty {
                unsetenv("DEEPSEEK_API_KEY")
            } else {
                setenv("DEEPSEEK_API_KEY", trimmed, 1)
            }
        }
        return ok
    }

    static func readDeepSeekApiKey() -> String? {
        if let stored = readString(account: deepSeekKeyAccount), !stored.isEmpty {
            return stored
        }
        if let env = ProcessInfo.processInfo.environment["DEEPSEEK_API_KEY"]?.trimmingCharacters(in: .whitespacesAndNewlines),
           !env.isEmpty
        {
            return env
        }
        return nil
    }

    static func hasDeepSeekApiKey() -> Bool {
        readDeepSeekApiKey() != nil
    }
}
