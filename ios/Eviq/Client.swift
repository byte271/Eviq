import Foundation

/// HTTPS client for one paired computer. The server's certificate is self-signed, so trust comes
/// only from its SHA-256 fingerprint matching the one in the pairing link.
final class Client: Sendable {
    enum Failure: LocalizedError {
        case rejected, status(Int)
        var errorDescription: String? {
            switch self {
            case .rejected: "The computer no longer accepts this pairing. Pair again."
            case .status(let code): "The computer answered with HTTP \(code)."
            }
        }
    }

    let pairing: Pairing
    private let urlSession: URLSession

    init(pairing: Pairing) {
        self.pairing = pairing
        let config = URLSessionConfiguration.ephemeral
        config.timeoutIntervalForRequest = 3600
        config.waitsForConnectivity = false
        let pinner = Pinner(fingerprint: pairing.fingerprint)
        urlSession = URLSession(configuration: config, delegate: pinner, delegateQueue: nil)
    }

    private func request(_ path: String, body: [String: Any]? = nil) throws -> URLRequest {
        var r = URLRequest(url: pairing.base.appendingPathComponent("api/\(path)"))
        r.setValue("Bearer \(pairing.token)", forHTTPHeaderField: "Authorization")
        if let body {
            r.httpMethod = "POST"
            r.setValue("application/json", forHTTPHeaderField: "Content-Type")
            r.httpBody = try JSONSerialization.data(withJSONObject: body)
        }
        return r
    }

    private static func check(_ response: URLResponse) throws {
        let code = (response as? HTTPURLResponse)?.statusCode ?? 0
        if code == 401 { throw Failure.rejected }
        if !(200..<300).contains(code) { throw Failure.status(code) }
    }

    func state() async throws -> [String: Any] {
        let (data, response) = try await urlSession.data(for: request("state"))
        try Self.check(response)
        return (try JSONSerialization.jsonObject(with: data) as? [String: Any]) ?? [:]
    }

    /// Server-sent events, one JSON object per `data:` line, until the connection drops.
    func events() -> AsyncThrowingStream<[String: Any], Error> {
        AsyncThrowingStream { continuation in
            let task = Task {
                do {
                    let (bytes, response) = try await urlSession.bytes(for: request("events"))
                    try Self.check(response)
                    for try await line in bytes.lines where line.hasPrefix("data: ") {
                        if let obj = try? JSONSerialization.jsonObject(with: Data(line.dropFirst(6).utf8)) as? [String: Any] {
                            continuation.yield(obj)
                        }
                    }
                    continuation.finish()
                } catch {
                    continuation.finish(throwing: error)
                }
            }
            continuation.onTermination = { _ in task.cancel() }
        }
    }

    /// Returns the HTTP status, so callers can tell "busy" (409) from success.
    @discardableResult
    func post(_ path: String, _ body: [String: Any]) async throws -> Int {
        let (_, response) = try await urlSession.data(for: request(path, body: body))
        let code = (response as? HTTPURLResponse)?.statusCode ?? 0
        if code == 401 { throw Failure.rejected }
        return code
    }
}

private final class Pinner: NSObject, URLSessionDelegate, Sendable {
    let fingerprint: String
    init(fingerprint: String) { self.fingerprint = fingerprint }

    func urlSession(_ session: URLSession, didReceive challenge: URLAuthenticationChallenge)
        async -> (URLSession.AuthChallengeDisposition, URLCredential?)
    {
        guard challenge.protectionSpace.authenticationMethod == NSURLAuthenticationMethodServerTrust,
              let trust = challenge.protectionSpace.serverTrust else { return (.performDefaultHandling, nil) }
        guard let chain = SecTrustCopyCertificateChain(trust) as? [SecCertificate], let leaf = chain.first,
              Pairing.fingerprint(of: SecCertificateCopyData(leaf) as Data) == fingerprint
        else { return (.cancelAuthenticationChallenge, nil) }
        return (.useCredential, URLCredential(trust: trust))
    }
}
