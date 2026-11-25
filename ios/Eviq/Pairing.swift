import CryptoKit
import Foundation
import Security

/// Everything needed to reach one computer: where it is, the certificate fingerprint to pin, and
/// the bearer token. Parsed from the `eviq://pair?...` link that `eviq serve --lan` prints, and
/// kept only in this device's Keychain.
struct Pairing: Codable, Hashable, Sendable {
    let host: String
    let port: Int
    let fingerprint: String
    let token: String

    enum Failure: LocalizedError {
        case notAPairingLink, unsupportedVersion, missing(String)
        var errorDescription: String? {
            switch self {
            case .notAPairingLink: "That is not an Eviq pairing link."
            case .unsupportedVersion: "This pairing link is from a newer Eviq. Update the app."
            case .missing(let field): "The pairing link is missing \(field)."
            }
        }
    }

    init(host: String, port: Int, fingerprint: String, token: String) {
        (self.host, self.port, self.fingerprint, self.token) = (host, port, fingerprint, token)
    }

    init(link: String) throws {
        guard let url = URLComponents(string: link.trimmingCharacters(in: .whitespacesAndNewlines)),
              url.scheme == "eviq", url.host == "pair" else { throw Failure.notAPairingLink }
        let q = Dictionary((url.queryItems ?? []).map { ($0.name, $0.value ?? "") }, uniquingKeysWith: { a, _ in a })
        guard q["v"] == "1" else { throw Failure.unsupportedVersion }
        func need(_ k: String, _ name: String) throws -> String {
            guard let v = q[k], !v.isEmpty else { throw Failure.missing(name) }
            return v
        }
        let host = try need("h", "the address")
        guard let port = Int(try need("p", "the port")), (1...65535).contains(port) else { throw Failure.missing("a valid port") }
        let fingerprint = try need("f", "the certificate fingerprint")
        guard fingerprint.count == 43 else { throw Failure.missing("a valid certificate fingerprint") }
        let token = try need("t", "the token")
        self.init(host: host, port: port, fingerprint: fingerprint, token: token)
    }

    var base: URL {
        let h = host.contains(":") ? "[\(host)]" : host
        return URL(string: "https://\(h):\(port)")!
    }

    /// Base64url (no padding) SHA-256, matching `eviq serve`.
    static func fingerprint(of der: Data) -> String {
        Data(SHA256.hash(data: der)).base64EncodedString()
            .replacingOccurrences(of: "+", with: "-")
            .replacingOccurrences(of: "/", with: "_")
            .replacingOccurrences(of: "=", with: "")
    }

    // MARK: Keychain

    private static let query: [String: String] = [
        kSecClass as String: kSecClassGenericPassword as String,
        kSecAttrService as String: "com.eusophic.eviq.pairing",
        kSecAttrAccount as String: "computer",
    ]

    static func load() -> Pairing? {
        var q: [String: Any] = query
        q[kSecReturnData as String] = true
        var out: CFTypeRef?
        guard SecItemCopyMatching(q as CFDictionary, &out) == errSecSuccess, let data = out as? Data else { return nil }
        return try? JSONDecoder().decode(Pairing.self, from: data)
    }

    func save() throws {
        Pairing.forget()
        var q: [String: Any] = Pairing.query
        q[kSecValueData as String] = try JSONEncoder().encode(self)
        q[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        let status = SecItemAdd(q as CFDictionary, nil)
        guard status == errSecSuccess else { throw NSError(domain: NSOSStatusErrorDomain, code: Int(status)) }
    }

    static func forget() {
        SecItemDelete(query as CFDictionary)
    }
}
