import Foundation
import Security

/// Lightweight iOS Keychain storage for sensitive tokens (DeepSeek API key, optional credentials).
enum KeychainStore {
    private static let service = "com.soarlab.ohmybeni"
    private static let deepSeekKeyAccount = "deepseek_api_key"

    static func saveString(_ value: String, account: String) -> Bool {
        let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let data = trimmed.data(using: .utf8) else { return false }

        let baseQuery: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]

        if trimmed.isEmpty {
            SecItemDelete(baseQuery as CFDictionary)
            return true
        }

        SecItemDelete(baseQuery as CFDictionary)
        var addQuery = baseQuery
        addQuery[kSecValueData as String] = data
        addQuery[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        let status = SecItemAdd(addQuery as CFDictionary, nil)
        return status == errSecSuccess
    }

    static func readString(account: String) -> String? {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne,
        ]
        var result: AnyObject?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        guard status == errSecSuccess, let data = result as? Data else {
            return nil
        }
        let s = String(data: data, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines)
        return (s?.isEmpty == false) ? s : nil
    }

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
        readString(account: deepSeekKeyAccount)
    }

    static func hasDeepSeekApiKey() -> Bool {
        if let k = readDeepSeekApiKey(), !k.isEmpty {
            return true
        }
        if let env = ProcessInfo.processInfo.environment["DEEPSEEK_API_KEY"], !env.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            return true
        }
        return false
    }
}
