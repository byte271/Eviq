import Foundation
import Network
import CryptoKit
import Security

struct Workspace: Decodable {
    struct Chat: Decodable, Equatable { let role, text: String }
    struct Session: Decodable, Identifiable { let id, title: String }
    struct Step: Decodable { let title: String; let done, error: Bool }
    struct Receipt: Decodable {
        let id, error: String
        let rows: [ToolRow]?
    }
    struct Approval: Decodable {
        struct File: Decodable { let full_path: String }
        let title, description, command, risk, risk_detail, network: String
        let reason: String?
        let remember: Bool?
        let files: [File]
        let preview: [String]?
    }
    let scope, project, session, title, model, mode, issue, reply: String
    let busy: Bool
    let sessions: [Session]
    let chat: [Chat]
    let steps: [Step]
    let approval: Approval?
    let ack: Receipt
    let controls: Controls?
}

struct ToolRow: Decodable {
    let title: String
    let detail, body, value: String?
    let selected: Bool?
}

struct Controls: Decodable {
    struct Option: Decodable { let value, label, hint: String }
    struct Member: Decodable, Identifiable { let id: Int; let member, state, detail: String }
    struct Agent: Decodable, Identifiable {
        let id, name, model: String
        let enabled: Bool
        let models: [String]
    }
    struct Checkpoint: Decodable { let n: Int; let label: String; let time: Double }
    struct PlanItem: Decodable { let text, status: String }

    let branch, notice, effort, aside: String
    let context, limit: Int
    let ensemble, planned: Bool
    let profiles: [ToolRow]
    let modes, efforts: [Option]
    let agents: [Agent]
    let members: [Member]
    let queue, changes: [String]
    let tasks: [PlanItem]
    let checkpoints: [Checkpoint]?
}

struct Pairing: Codable, Equatable {
    let host: String
    let pin: String
    let token: String
    var invite = ""
    var code = ""

    static func privateHost(_ value: String) -> Bool {
        guard let ip = IPv4Address(value) else { return false }
        let octets = Array(ip.rawValue)
        switch (octets[0], octets[1]) {
        case (10, _), (172, 16...31), (192, 168), (100, 64...127): return true
        default: return false
        }
    }

    static func scan(_ text: String) -> Self? {
        let fields = text.components(separatedBy: ":")
        guard fields.count == 5, fields[0] == "eviq", fields[1] == "1", privateHost(fields[2]),
              fields[3...4].allSatisfy({ $0.wholeMatch(of: #/[A-Za-z0-9_-]{43}/#) != nil }) else { return nil }
        return Self(host: fields[2], pin: fields[3], token: "", invite: fields[4])
    }

    private static let query: [String: Any] = [
        kSecClass as String: kSecClassGenericPassword,
        kSecAttrService as String: "com.eviq.remote",
        kSecAttrAccount as String: "paired-desktop"
    ]

    static func saved() -> Self? {
        var search = query
        search[kSecReturnData as String] = true
        var result: CFTypeRef?
        guard SecItemCopyMatching(search as CFDictionary, &result) == errSecSuccess,
              let data = result as? Data else { return nil }
        return try? JSONDecoder().decode(Self.self, from: data)
    }

    static func forget() { SecItemDelete(query as CFDictionary) }

    func save() -> Bool {
        guard !token.isEmpty, !pin.isEmpty, let data = try? JSONEncoder().encode(self) else { return false }
        let attributes = [kSecValueData as String: data as Any,
                          kSecAttrAccessible as String: kSecAttrAccessibleWhenUnlockedThisDeviceOnly]
        let status = SecItemUpdate(Self.query as CFDictionary, attributes as CFDictionary)
        if status == errSecItemNotFound {
            return SecItemAdd(Self.query.merging(attributes) { _, new in new } as CFDictionary, nil) == errSecSuccess
        }
        return status == errSecSuccess
    }
}

struct Frames {
    private var tail = Data()

    mutating func append(_ data: Data) throws -> [Data] {
        var start = data.startIndex
        var lines: [Data] = []
        while let end = data[start...].firstIndex(of: 10) {
            tail.append(data[start..<end])
            guard tail.count <= 2_000_000 else { throw URLError(.dataLengthExceedsMaximum) }
            lines.append(tail)
            tail = Data()
            start = end + 1
        }
        tail.append(data[start...])
        guard tail.count <= 2_000_000 else { throw URLError(.dataLengthExceedsMaximum) }
        return lines
    }

    static func request(_ fields: [String: String]) -> Data? {
        guard let json = try? JSONEncoder().encode(fields), json.count <= 64_000 else { return nil }
        var length = UInt32(json.count).bigEndian
        return withUnsafeBytes(of: &length) { Data($0) } + json
    }
}

final class Channel {
    enum Event {
        case compare(String), paired(Pairing), state(Workspace), closed(String)
    }
    private struct Envelope: Decodable { let type: String; let token: String? }
    private let credentials: Pairing
    private let report: (Event) -> Void
    private let queue = DispatchQueue(label: "com.eviq.secure-link", qos: .userInitiated)
    private var peer = ""
    private var frames = Frames()
    private var socket: NWConnection!
    private var authenticated = false
    private var lastRead = Date()
    private var heartbeat: DispatchSourceTimer?

    init(_ credentials: Pairing, report: @escaping (Event) -> Void) {
        self.credentials = credentials
        self.report = report
        let tls = NWProtocolTLS.Options()
        sec_protocol_options_set_min_tls_protocol_version(tls.securityProtocolOptions, .TLSv13)
        sec_protocol_options_set_tls_resumption_enabled(tls.securityProtocolOptions, false)
        sec_protocol_options_set_verify_block(tls.securityProtocolOptions, { [weak self] _, trust, done in
            guard let self, let chain = SecTrustCopyCertificateChain(sec_trust_copy_ref(trust).takeRetainedValue()) as? [SecCertificate],
                  let leaf = chain.first else { done(false); return }
            let digest = SHA256.hash(data: SecCertificateCopyData(leaf) as Data)
            peer = Data(digest).base64EncodedString().replacingOccurrences(of: "+", with: "-")
                .replacingOccurrences(of: "/", with: "_").replacingOccurrences(of: "=", with: "")
            // First manual link also requires a matching TLS exporter code on the computer.
            done(credentials.pin == peer || (!credentials.code.isEmpty && credentials.token.isEmpty))
        }, queue)
        let tcp = NWProtocolTCP.Options()
        tcp.noDelay = true
        socket = NWConnection(host: .init(credentials.host), port: 48129, using: NWParameters(tls: tls, tcp: tcp))
        socket.stateUpdateHandler = { [weak self] state in
            switch state {
            case .ready: self?.begin()
            case .failed: self?.fail()
            default: break
            }
        }
    }

    func start() {
        socket.start(queue: queue)
        queue.asyncAfter(deadline: .now() + 12) { [weak self] in
            if self?.socket.state != .ready { self?.fail() }
        }
    }

    func cancel() {
        socket.cancel()
        queue.async { [weak self] in self?.heartbeat?.cancel() }
    }

    private func fail(_ message: String = "Check the address, pairing code and network.") {
        guard socket.state != .cancelled else { return }
        cancel()
        report(.closed(message))
    }

    private func begin() {
        if !credentials.code.isEmpty {
            guard let metadata = socket.metadata(definition: NWProtocolTLS.definition) as? NWProtocolTLS.Metadata,
                  let result = sec_protocol_metadata_create_secret(metadata.securityProtocolMetadata, 13, "EXPORTER-Eviq", 4)
            else { fail("Use the QR code to pair securely."); return }
            let bytes = result as DispatchData
            let number = bytes.reduce(UInt32(0)) { ($0 << 8) | UInt32($1) }
            report(.compare(String(format: "%06u", number % 1_000_000)))
        }
        send(["token": credentials.token, "invite": credentials.invite, "code": credentials.code])
        let timer = DispatchSource.makeTimerSource(queue: queue)
        heartbeat = timer
        timer.schedule(deadline: .now() + 8, repeating: 8)
        timer.setEventHandler { [weak self] in
            guard let self else { return }
            if Date().timeIntervalSince(lastRead) > (authenticated ? 25 : 45) { fail(); return }
            if authenticated { send(["type": "ping"]) }
        }
        timer.resume()
        receive()
    }

    func send(_ fields: [String: String]) {
        guard let bytes = Frames.request(fields) else { return }
        socket.send(content: bytes, completion: .contentProcessed { [weak self] error in
            if error != nil { self?.fail() }
        })
    }

    private func receive() {
        socket.receive(minimumIncompleteLength: 1, maximumLength: 65536) { [weak self] data, _, complete, error in
            guard let self else { return }
            do {
                if let data {
                    for line in try frames.append(data) {
                        let envelope = try JSONDecoder().decode(Envelope.self, from: line)
                        lastRead = Date()
                        switch envelope.type {
                        case "paired":
                            guard let token = envelope.token, token.utf8.count == 43, !peer.isEmpty else { fail(); return }
                            authenticated = true
                            report(.paired(Pairing(host: credentials.host, pin: peer, token: token)))
                        case "state" where authenticated:
                            report(.state(try JSONDecoder().decode(Workspace.self, from: line)))
                        case "ping": break
                        default: fail(); return
                        }
                    }
                }
                if complete || error != nil { fail() } else { receive() }
            } catch { fail("Update Eviq on your computer and pair again.") }
        }
    }
}
